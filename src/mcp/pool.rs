//! Process-level MCP stdio pool.
//!
//! One dedicated runtime thread owns child processes and JSON-RPC I/O so the
//! turn's current-thread runtime never holds a `Child`. Settings hop via
//! `on_hub`; tool calls hop via [`McpConnectionPool::block_on_hub`]. Inner
//! helpers must not nest those hops (the hub has one worker).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::runtime::Handle;
use tokio::sync::Mutex;

use super::{McpClient, McpStdioClient, McpToolSchema};
use crate::config::schema::McpServerDefinition;
use crate::types::{LitecodeError, Result};

const START_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpRunState {
    Stopped,
    Starting,
    Running,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpServerSnapshot {
    pub status: McpRunState,
    pub tools: Vec<McpToolSchema>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Default for McpServerSnapshot {
    fn default() -> Self {
        Self {
            status: McpRunState::Stopped,
            tools: Vec::new(),
            error: None,
        }
    }
}

struct Entry {
    status: McpRunState,
    error: Option<String>,
    client: Option<Arc<Mutex<McpClient>>>,
    schemas: Vec<McpToolSchema>,
    def: Option<McpServerDefinition>,
    cwd: Option<PathBuf>,
}

impl Entry {
    fn stopped() -> Self {
        Self {
            status: McpRunState::Stopped,
            error: None,
            client: None,
            schemas: Vec::new(),
            def: None,
            cwd: None,
        }
    }

    fn snapshot(&self) -> McpServerSnapshot {
        McpServerSnapshot {
            status: self.status,
            tools: self.schemas.clone(),
            error: self.error.clone(),
        }
    }
}

type Inner = Arc<Mutex<HashMap<String, Entry>>>;

/// Process-level MCP stdio connections. One child per server id until Stop/Restart.
static SHARED_MCP_RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
    std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name("litecode-mcp")
            .build()
            .expect("shared mcp runtime")
    });

pub struct McpConnectionPool {
    inner: Inner,
    handle: Handle,
}

impl McpConnectionPool {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            handle: SHARED_MCP_RUNTIME.handle().clone(),
        }
    }

    /// Hop `fut` onto the MCP hub and await it. Does not block the caller thread.
    pub(crate) async fn on_hub<T: Send + 'static>(
        &self,
        fut: impl Future<Output = T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.handle.spawn(async move {
            let _ = tx.send(fut.await);
        });
        rx.await
            .map_err(|_| LitecodeError::ToolExecution("MCP hub runtime unavailable".into()))
    }

    /// Drive a future on the MCP hub from a sync caller.
    ///
    /// Always waits on a side thread: turn runtime is current-thread, so
    /// `blocking_recv` on the caller would panic.
    pub fn block_on_hub<T: Send + 'static>(
        &self,
        fut: impl Future<Output = T> + Send + 'static,
    ) -> Result<T> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.handle.spawn(async move {
            let _ = tx.send(fut.await);
        });
        let (otx, orx) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = otx.send(rx.blocking_recv());
        });
        orx.recv()
            .map_err(|_| LitecodeError::ToolExecution("MCP hub runtime unavailable".into()))?
            .map_err(|_| LitecodeError::ToolExecution("MCP hub runtime unavailable".into()))
    }

    pub async fn snapshot(&self, id: &str) -> McpServerSnapshot {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        self.on_hub(async move {
            inner
                .lock()
                .await
                .get(&id)
                .map(Entry::snapshot)
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }

    pub async fn snapshots(&self) -> HashMap<String, McpServerSnapshot> {
        let inner = Arc::clone(&self.inner);
        self.on_hub(async move {
            inner
                .lock()
                .await
                .iter()
                .map(|(id, e)| (id.clone(), e.snapshot()))
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    pub async fn schemas(&self, id: &str) -> Vec<McpToolSchema> {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        self.on_hub(async move {
            inner
                .lock()
                .await
                .get(&id)
                .map(|e| e.schemas.clone())
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default()
    }

    /// Spawn (or reuse a live process) and handshake. Idempotent while Running
    /// with the same definition and cwd; definition changes restart.
    pub async fn start(
        &self,
        id: &str,
        def: &McpServerDefinition,
        cwd: Option<PathBuf>,
    ) -> Result<Vec<McpToolSchema>> {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        let def = def.clone();
        self.on_hub(async move { start_inner(&inner, &id, &def, cwd).await })
            .await?
    }

    pub async fn stop(&self, id: &str) {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        let _ = self
            .on_hub(async move {
                stop_inner(&inner, &id).await;
            })
            .await;
    }

    pub async fn restart(
        &self,
        id: &str,
        def: &McpServerDefinition,
        cwd: Option<PathBuf>,
    ) -> Result<Vec<McpToolSchema>> {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        let def = def.clone();
        self.on_hub(async move {
            stop_inner(&inner, &id).await;
            start_inner(&inner, &id, &def, cwd).await
        })
        .await?
    }

    pub async fn stop_all(&self) {
        let inner = Arc::clone(&self.inner);
        let _ = self
            .on_hub(async move {
                stop_all_inner(&inner).await;
            })
            .await;
    }

    /// Clear stale Error states for MCP servers bridged to `app_id` via `app-mcp`.
    pub async fn clear_errors_for_app(&self, app_id: &str) {
        let inner = Arc::clone(&self.inner);
        let app_id = app_id.to_string();
        let _ = self
            .on_hub(async move {
                let mut map = inner.lock().await;
                for entry in map.values_mut() {
                    if entry.status != McpRunState::Error {
                        continue;
                    }
                    let matches_app = entry.def.as_ref().is_some_and(|def| {
                        def.args
                            .windows(2)
                            .any(|pair| pair[0] == "app-mcp" && pair[1] == app_id)
                    });
                    if matches_app {
                        entry.status = McpRunState::Stopped;
                        entry.error = None;
                    }
                }
            })
            .await;
    }

    /// Start if needed, then return the live client. Used by tests.
    pub async fn get_or_create(
        &self,
        server_key: &str,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Arc<Mutex<McpClient>>> {
        let inner = Arc::clone(&self.inner);
        let server_key = server_key.to_string();
        let def = McpServerDefinition {
            command: command.to_string(),
            args: args.to_vec(),
            env: env.clone(),
            transport: crate::config::schema::McpTransport::Stdio,
            ..Default::default()
        };
        self.on_hub(async move { get_or_create_inner(&inner, &server_key, &def, None).await })
            .await?
    }

    /// Must run on the MCP hub (via [`Self::block_on_hub`] / [`Self::on_hub`]).
    ///
    /// `timeout_secs` bounds each JSON-RPC read (ISSUE-034); on timeout/cancel
    /// the client is marked dirty and this method kills + drops the entry so
    /// the next call rebuilds a clean connection.
    pub(crate) async fn call_on_hub(
        &self,
        server_key: &str,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: Option<PathBuf>,
        tool_name: &str,
        input: serde_json::Value,
        timeout_secs: u64,
    ) -> Result<serde_json::Value> {
        let timeout_secs = if timeout_secs == 0 {
            crate::config::schema::DEFAULT_MCP_TOOL_TIMEOUT_SECS
        } else {
            timeout_secs
        };
        let def = McpServerDefinition {
            command: command.to_string(),
            args: args.to_vec(),
            env: env.clone(),
            transport: crate::config::schema::McpTransport::Stdio,
            timeout: timeout_secs,
        };
        // start_inner rebuilds when the cached client is dirty/dead.
        let client = get_or_create_inner(&self.inner, server_key, &def, cwd).await?;
        let (result, dirty) = {
            let mut guard = client.lock().await;
            guard.set_request_timeout(Duration::from_secs(timeout_secs));
            let result = call_initialized(&mut guard, tool_name, input).await;
            let dirty = guard.is_dirty();
            (result, dirty)
        };
        match result {
            Ok(value) => Ok(value),
            Err(e) => {
                // Timeout/cancel/protocol failure may leave a stale BufReader.
                // Prefer kill+drop rebuild over blind drain (ISSUE-034).
                if dirty {
                    stop_inner(&self.inner, server_key).await;
                }
                Err(e)
            }
        }
    }

    pub(crate) async fn stop_on_hub(&self, id: &str) {
        stop_inner(&self.inner, id).await;
    }

    /// Force-kill one server's process tree (group kill on Unix / taskkill /T
    /// on Windows via `McpStdioClient::kill`). Used when a call times out.
    pub async fn kill_child(&self, id: &str) {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        let _ = self
            .on_hub(async move {
                let client = inner.lock().await.get(&id).and_then(|e| e.client.clone());
                if let Some(client) = client {
                    client.lock().await.kill().await;
                }
            })
            .await;
    }

    pub async fn child_alive(&self, id: &str) -> bool {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        self.on_hub(async move {
            let client = inner.lock().await.get(&id).and_then(|e| e.client.clone());
            match client {
                Some(c) => c.lock().await.is_alive().await,
                None => false,
            }
        })
        .await
        .unwrap_or(false)
    }
}

impl Default for McpConnectionPool {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for McpConnectionPool {
    fn drop(&mut self) {
        if let Ok(mut map) = self.inner.try_lock() {
            for (_, entry) in map.drain() {
                if let Some(client) = entry.client
                    && let Ok(mut guard) = client.try_lock()
                {
                    guard.start_kill();
                }
            }
            return;
        }
        // 锁被占用时不能放任子进程泄漏：交给共享 hub 异步收口。
        let inner = Arc::clone(&self.inner);
        self.handle.spawn(async move {
            stop_all_inner(&inner).await;
        });
    }
}

async fn start_inner(
    inner: &Inner,
    id: &str,
    def: &McpServerDefinition,
    cwd: Option<PathBuf>,
) -> Result<Vec<McpToolSchema>> {
    if matches!(
        def.transport,
        crate::config::schema::McpTransport::Remote { .. }
    ) {
        return Err(LitecodeError::ToolExecution(
            "stdio MCP lifecycle currently supports stdio servers".into(),
        ));
    }
    if def.command.trim().is_empty() {
        return Err(LitecodeError::ToolExecution(
            "MCP stdio server command must not be empty".into(),
        ));
    }
    loop {
        {
            let mut map = inner.lock().await;
            let entry = map.entry(id.to_string()).or_insert_with(Entry::stopped);
            match entry.status {
                McpRunState::Running => {
                    let same_def = entry.def.as_ref() == Some(def) && entry.cwd == cwd;
                    if same_def && let Some(client) = &entry.client {
                        let mut c = client.lock().await;
                        let alive = c.is_alive().await;
                        let dirty = c.is_dirty();
                        drop(c);
                        if alive && !dirty {
                            return Ok(entry.schemas.clone());
                        }
                        // Dead or dirty (ISSUE-034): tear down and respawn.
                    }
                    drop(map);
                    stop_inner(inner, id).await;
                    continue;
                }
                McpRunState::Starting => {
                    drop(map);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
                McpRunState::Stopped | McpRunState::Error => {
                    *entry = Entry {
                        status: McpRunState::Starting,
                        error: None,
                        client: None,
                        schemas: Vec::new(),
                        def: Some(def.clone()),
                        cwd: cwd.clone(),
                    };
                }
            }
        }
        break;
    }

    let handshake = tokio::time::timeout(
        START_TIMEOUT,
        spawn_and_list(&def.command, &def.args, &def.env, cwd.as_deref()),
    )
    .await;

    let mut map = inner.lock().await;
    let entry = map.entry(id.to_string()).or_insert_with(Entry::stopped);
    match handshake {
        Ok(Ok((client, schemas))) => {
            *entry = Entry {
                status: McpRunState::Running,
                error: None,
                client: Some(Arc::new(Mutex::new(client))),
                schemas: schemas.clone(),
                def: Some(def.clone()),
                cwd,
            };
            Ok(schemas)
        }
        Ok(Err(e)) => {
            let msg = e.to_string();
            *entry = Entry {
                status: McpRunState::Error,
                error: Some(msg.clone()),
                client: None,
                schemas: Vec::new(),
                def: Some(def.clone()),
                cwd,
            };
            Err(LitecodeError::ToolExecution(msg))
        }
        Err(_) => {
            let msg = format!(
                "MCP start timed out after {}s ({})",
                START_TIMEOUT.as_secs(),
                def.command
            );
            *entry = Entry {
                status: McpRunState::Error,
                error: Some(msg.clone()),
                client: None,
                schemas: Vec::new(),
                def: Some(def.clone()),
                cwd,
            };
            Err(LitecodeError::ToolExecution(msg))
        }
    }
}

async fn stop_inner(inner: &Inner, id: &str) {
    let client = {
        let mut map = inner.lock().await;
        let Some(entry) = map.get_mut(id) else {
            return;
        };
        let client = entry.client.take();
        *entry = Entry::stopped();
        client
    };
    if let Some(client) = client {
        client.lock().await.kill().await;
    }
}

async fn stop_all_inner(inner: &Inner) {
    let ids: Vec<String> = inner.lock().await.keys().cloned().collect();
    for id in ids {
        stop_inner(inner, &id).await;
    }
}

async fn get_or_create_inner(
    inner: &Inner,
    server_key: &str,
    def: &McpServerDefinition,
    cwd: Option<PathBuf>,
) -> Result<Arc<Mutex<McpClient>>> {
    start_inner(inner, server_key, def, cwd).await?;
    let map = inner.lock().await;
    let entry = map.get(server_key).ok_or_else(|| {
        LitecodeError::ToolExecution(format!("MCP server '{server_key}' is not available"))
    })?;
    entry.client.clone().ok_or_else(|| {
        LitecodeError::ToolExecution(format!("MCP server '{server_key}' is not available"))
    })
}

async fn spawn_and_list(
    command: &str,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: Option<&std::path::Path>,
) -> Result<(McpClient, Vec<McpToolSchema>)> {
    let mut client = McpClient::Stdio(McpStdioClient::new(command, args, env, cwd)?);
    let schemas = client.tool_schemas().await?;
    Ok((client, schemas))
}

async fn call_initialized(
    guard: &mut McpClient,
    tool_name: &str,
    input: serde_json::Value,
) -> Result<serde_json::Value> {
    if guard.needs_initialize() {
        guard.initialize().await?;
    }
    guard.call_tool(tool_name, input).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clear_errors_for_app_only_resets_matching_app_mcp_errors() {
        let pool = McpConnectionPool::new();
        {
            let mut map = pool.inner.lock().await;
            map.insert(
                "workspace:nocodb".into(),
                Entry {
                    status: McpRunState::Error,
                    error: Some("not running".into()),
                    client: None,
                    schemas: vec![],
                    def: Some(McpServerDefinition {
                        command: "litecode".into(),
                        args: vec!["app-mcp".into(), "nocodb".into(), "--path".into(), "/mcp/a".into()],
                        ..Default::default()
                    }),
                    cwd: None,
                },
            );
            map.insert(
                "workspace:other".into(),
                Entry {
                    status: McpRunState::Error,
                    error: Some("broken".into()),
                    client: None,
                    schemas: vec![],
                    def: Some(McpServerDefinition {
                        command: "npx".into(),
                        args: vec!["other-mcp".into()],
                        ..Default::default()
                    }),
                    cwd: None,
                },
            );
        }

        pool.clear_errors_for_app("nocodb").await;

        let noco = pool.snapshot("workspace:nocodb").await;
        assert_eq!(noco.status, McpRunState::Stopped);
        assert!(noco.error.is_none());

        let other = pool.snapshot("workspace:other").await;
        assert_eq!(other.status, McpRunState::Error);
    }
}
