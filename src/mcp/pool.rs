//! Process-level MCP stdio/HTTP connection pool.
//!
//! One dedicated runtime thread owns child processes and JSON-RPC I/O so the
//! turn's current-thread runtime never holds a `Child`. Connections are stored
//! as lock-free `Arc<McpClient>` handles so concurrent `Promise.all` calls run
//! in parallel without serializing on a per-server mutex.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use tokio::runtime::Handle;
use tokio::sync::{Mutex, broadcast};
use tokio_util::sync::CancellationToken;

use super::{
    AppInstanceResolver, McpClient, McpHostBridge, McpHttpClient, McpResource, McpResourceContent,
    McpServerNotification, McpStdioClient, McpToolSchema,
};
use crate::config::schema::{McpServerDefinition, McpTransport};
use crate::types::{LitecodeError, Result};

const START_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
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

/// Deterministic SHA-256 fingerprint of an MCP server definition + working directory.
/// Used to detect config changes and trigger automatic hot-restart without manual intervention.
pub fn definition_hash(def: &McpServerDefinition, cwd: Option<&std::path::Path>) -> String {
    use sha2::{Digest, Sha256};
    const SEP: &[u8] = &[0u8];
    let mut hasher = Sha256::new();
    hasher.update(if def.enabled { b"1" } else { b"0" });
    hasher.update(SEP);
    hasher.update(def.command.as_bytes());
    hasher.update(SEP);
    for arg in &def.args {
        hasher.update(arg.as_bytes());
        hasher.update(SEP);
    }
    let mut env_pairs: Vec<(&String, &String)> = def.env.iter().collect();
    env_pairs.sort_by(|a, b| a.0.cmp(b.0));
    for (k, v) in env_pairs {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
        hasher.update(SEP);
    }
    match &def.transport {
        McpTransport::Stdio => {
            hasher.update(b"stdio");
            hasher.update(SEP);
        }
        McpTransport::Remote { url, headers } => {
            hasher.update(b"remote");
            hasher.update(SEP);
            hasher.update(url.as_bytes());
            hasher.update(SEP);
            let mut hdrs: Vec<(&String, &String)> = headers.iter().collect();
            hdrs.sort_by(|a, b| a.0.cmp(b.0));
            for (k, v) in hdrs {
                hasher.update(k.as_bytes());
                hasher.update(b":");
                hasher.update(v.as_bytes());
                hasher.update(SEP);
            }
        }
        McpTransport::App {
            app_id,
            path,
            headers,
        } => {
            hasher.update(b"app");
            hasher.update(SEP);
            hasher.update(app_id.as_bytes());
            hasher.update(SEP);
            hasher.update(path.as_bytes());
            hasher.update(SEP);
            let mut hdrs: Vec<(&String, &String)> = headers.iter().collect();
            hdrs.sort_by(|a, b| a.0.cmp(b.0));
            for (k, v) in hdrs {
                hasher.update(k.as_bytes());
                hasher.update(b":");
                hasher.update(v.as_bytes());
                hasher.update(SEP);
            }
        }
        McpTransport::InProcess { server_id } => {
            hasher.update(b"in_process");
            hasher.update(SEP);
            hasher.update(server_id.as_bytes());
            hasher.update(SEP);
        }
    }
    hasher.update(def.timeout.to_le_bytes());
    if let Some(dir) = cwd {
        hasher.update(dir.to_string_lossy().as_bytes());
    }
    format!("{:x}", hasher.finalize())
}

struct Entry {
    status: McpRunState,
    error: Option<String>,
    client: Option<Arc<McpClient>>,
    schemas: Vec<McpToolSchema>,
    def: Option<McpServerDefinition>,
    def_hash: Option<String>,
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
            def_hash: None,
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

static SHARED_MCP_RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
    std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .thread_name("litecode-mcp")
            .build()
            .expect("shared mcp runtime")
    });

type ResolverSlot = Arc<std::sync::RwLock<Option<AppInstanceResolver>>>;
type BridgeSlot = Arc<std::sync::RwLock<Option<Arc<dyn McpHostBridge>>>>;

pub struct McpConnectionPool {
    inner: Inner,
    handle: Handle,
    app_resolver: ResolverSlot,
    host_bridge: BridgeSlot,
    notifications_tx: broadcast::Sender<McpServerNotification>,
}

impl McpConnectionPool {
    pub fn new() -> Self {
        let (notifications_tx, _) = broadcast::channel(128);
        Self {
            inner: Arc::new(Mutex::new(HashMap::new())),
            handle: SHARED_MCP_RUNTIME.handle().clone(),
            app_resolver: Arc::new(std::sync::RwLock::new(None)),
            host_bridge: Arc::new(std::sync::RwLock::new(None)),
            notifications_tx,
        }
    }

    pub fn set_app_resolver(&self, resolver: AppInstanceResolver) {
        *self.app_resolver.write().expect("app resolver lock") = Some(resolver);
    }

    pub fn set_host_bridge(&self, bridge: Arc<dyn McpHostBridge>) {
        *self.host_bridge.write().expect("host bridge lock") = Some(bridge);
    }

    pub fn subscribe_notifications(&self) -> broadcast::Receiver<McpServerNotification> {
        self.notifications_tx.subscribe()
    }

    /// OS PIDs of all currently live stdio MCP child processes in this pool.
    pub async fn active_pids(&self) -> Vec<u32> {
        let guard = self.inner.lock().await;
        let mut pids: Vec<u32> = guard
            .values()
            .filter_map(|entry| entry.client.as_ref().and_then(|client| client.pid()))
            .collect();
        pids.sort_unstable();
        pids.dedup();
        pids
    }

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

    pub async fn start(
        &self,
        id: &str,
        def: &McpServerDefinition,
        cwd: Option<PathBuf>,
    ) -> Result<Vec<McpToolSchema>> {
        let inner = Arc::clone(&self.inner);
        let resolver = Arc::clone(&self.app_resolver);
        let bridge = Arc::clone(&self.host_bridge);
        let notify = self.notifications_tx.clone();
        let id = id.to_string();
        let def = def.clone();
        self.on_hub(async move { start_inner(&inner, &resolver, &bridge, &notify, &id, &def, cwd).await })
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
        let resolver = Arc::clone(&self.app_resolver);
        let bridge = Arc::clone(&self.host_bridge);
        let notify = self.notifications_tx.clone();
        let id = id.to_string();
        let def = def.clone();
        self.on_hub(async move {
            stop_inner(&inner, &id).await;
            start_inner(&inner, &resolver, &bridge, &notify, &id, &def, cwd).await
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

    /// Stop and reap any external (`workspace:` / `global:`) MCP child processes whose pool key
    /// is no longer present in `active_pool_keys` (e.g. plugin disabled or server removed).
    /// Built-in core/mind servers are never touched.
    pub async fn reconcile_external_servers(&self, active_pool_keys: &std::collections::HashSet<String>) {
        let inner = Arc::clone(&self.inner);
        let active = active_pool_keys.clone();
        let _ = self
            .on_hub(async move {
                let stale: Vec<String> = {
                    let map = inner.lock().await;
                    map.keys()
                        .filter(|k| {
                            (k.starts_with("workspace:") || k.starts_with("global:"))
                                && !active.contains(*k)
                        })
                        .cloned()
                        .collect()
                };
                for key in stale {
                    stop_inner(&inner, &key).await;
                    inner.lock().await.remove(&key);
                }
            })
            .await;
    }

    pub async fn clear_errors_for_app(&self, target_app_id: &str) {
        let inner = Arc::clone(&self.inner);
        let target_app_id = target_app_id.to_string();
        let _ = self
            .on_hub(async move {
                let mut map = inner.lock().await;
                for entry in map.values_mut() {
                    if entry.status != McpRunState::Error {
                        continue;
                    }
                    let matches = entry.def.as_ref().is_some_and(|def| {
                        matches!(&def.transport, McpTransport::App { app_id, .. } if app_id == &target_app_id)
                    });
                    if matches {
                        entry.status = McpRunState::Stopped;
                        entry.error = None;
                    }
                }
            })
            .await;
    }

    pub async fn get_or_create(
        &self,
        server_key: &str,
        command: &str,
        args: &[String],
        env: &HashMap<String, String>,
    ) -> Result<Arc<McpClient>> {
        let inner = Arc::clone(&self.inner);
        let resolver = Arc::clone(&self.app_resolver);
        let bridge = Arc::clone(&self.host_bridge);
        let notify = self.notifications_tx.clone();
        let server_key = server_key.to_string();
        let def = McpServerDefinition {
            command: command.to_string(),
            args: args.to_vec(),
            env: env.clone(),
            transport: McpTransport::Stdio,
            ..Default::default()
        };
        self.on_hub(async move {
            get_or_create_inner(&inner, &resolver, &bridge, &notify, &server_key, &def, None).await
        })
        .await?
    }

    pub async fn notify_roots_list_changed(&self) {
        let inner = Arc::clone(&self.inner);
        let _ = self
            .on_hub(async move {
                let clients: Vec<Arc<McpClient>> = inner
                    .lock()
                    .await
                    .values()
                    .filter_map(|e| e.client.clone())
                    .collect();
                for client in clients {
                    client.notify_roots_list_changed();
                }
            })
            .await;
    }

    pub async fn list_resources(&self, server_key: &str) -> Result<Vec<McpResource>> {
        let inner = Arc::clone(&self.inner);
        let key = server_key.to_string();
        self.on_hub(async move {
            let client = inner
                .lock()
                .await
                .get(&key)
                .and_then(|e| e.client.clone())
                .ok_or_else(|| {
                    LitecodeError::ToolExecution(format!("MCP server '{key}' is not running"))
                })?;
            client.list_resources().await
        })
        .await?
    }

    pub async fn read_resource(
        &self,
        server_key: &str,
        uri: &str,
    ) -> Result<Vec<McpResourceContent>> {
        let inner = Arc::clone(&self.inner);
        let key = server_key.to_string();
        let uri = uri.to_string();
        self.on_hub(async move {
            let client = inner
                .lock()
                .await
                .get(&key)
                .and_then(|e| e.client.clone())
                .ok_or_else(|| {
                    LitecodeError::ToolExecution(format!("MCP server '{key}' is not running"))
                })?;
            client.read_resource(&uri).await
        })
        .await?
    }

    pub async fn subscribe_resource(&self, server_key: &str, uri: &str) -> Result<()> {
        let inner = Arc::clone(&self.inner);
        let key = server_key.to_string();
        let uri = uri.to_string();
        self.on_hub(async move {
            let client = inner
                .lock()
                .await
                .get(&key)
                .and_then(|e| e.client.clone())
                .ok_or_else(|| {
                    LitecodeError::ToolExecution(format!("MCP server '{key}' is not running"))
                })?;
            client.subscribe_resource(&uri).await
        })
        .await?
    }

    pub async fn unsubscribe_resource(&self, server_key: &str, uri: &str) -> Result<()> {
        let inner = Arc::clone(&self.inner);
        let key = server_key.to_string();
        let uri = uri.to_string();
        self.on_hub(async move {
            let client = inner
                .lock()
                .await
                .get(&key)
                .and_then(|e| e.client.clone())
                .ok_or_else(|| {
                    LitecodeError::ToolExecution(format!("MCP server '{key}' is not running"))
                })?;
            client.unsubscribe_resource(&uri).await
        })
        .await?
    }

    pub async fn running_keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        let inner = Arc::clone(&self.inner);
        let prefix = prefix.to_string();
        self.on_hub(async move {
            inner
                .lock()
                .await
                .iter()
                .filter(|(k, e)| k.starts_with(&prefix) && e.status == McpRunState::Running)
                .map(|(k, _)| k.clone())
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    pub async fn call_running_tool(
        &self,
        server_key: &str,
        tool_name: &str,
        input: serde_json::Value,
        timeout_secs: u64,
    ) -> Result<serde_json::Value> {
        self.call_running_tool_with_meta(server_key, tool_name, input, None, timeout_secs)
            .await
    }

    pub async fn call_running_tool_with_meta(
        &self,
        server_key: &str,
        tool_name: &str,
        input: serde_json::Value,
        meta: Option<serde_json::Value>,
        timeout_secs: u64,
    ) -> Result<serde_json::Value> {
        let inner = Arc::clone(&self.inner);
        let key = server_key.to_string();
        let tool_name = tool_name.to_string();
        self.on_hub(async move {
            let client = inner
                .lock()
                .await
                .get(&key)
                .and_then(|e| e.client.clone())
                .ok_or_else(|| {
                    LitecodeError::ToolExecution(format!("MCP server '{key}' is not running"))
                })?;
            client
                .call_tool_with_options(
                    &tool_name,
                    input,
                    meta,
                    Some(Duration::from_secs(timeout_secs)),
                    None,
                )
                .await
        })
        .await?
    }

    pub(crate) async fn call_on_hub(
        &self,
        server_key: &str,
        def: &McpServerDefinition,
        cwd: Option<PathBuf>,
        tool_name: &str,
        input: serde_json::Value,
        meta: Option<serde_json::Value>,
        timeout_secs: u64,
        cancel: CancellationToken,
    ) -> Result<serde_json::Value> {
        let timeout_secs = if timeout_secs == 0 {
            crate::config::schema::DEFAULT_MCP_TOOL_TIMEOUT_SECS
        } else {
            timeout_secs
        };
        let client = get_or_create_inner(
            &self.inner,
            &self.app_resolver,
            &self.host_bridge,
            &self.notifications_tx,
            server_key,
            def,
            cwd,
        )
        .await?;

        if client.needs_initialize() {
            client.initialize().await?;
        }
        let result = client
            .call_tool_with_options(
                tool_name,
                input,
                meta,
                Some(Duration::from_secs(timeout_secs)),
                Some(&cancel),
            )
            .await;

        match result {
            Ok(value) => Ok(value),
            Err(e) => {
                // Only evict if the underlying process/transport actually died;
                // never kill a healthy server on a single-request timeout or cancel.
                if !client.is_alive().await {
                    stop_inner(&self.inner, server_key).await;
                }
                Err(e)
            }
        }
    }

    pub async fn kill_child(&self, id: &str) {
        let inner = Arc::clone(&self.inner);
        let id = id.to_string();
        let _ = self
            .on_hub(async move {
                let client = inner.lock().await.get(&id).and_then(|e| e.client.clone());
                if let Some(client) = client {
                    client.kill().await;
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
                Some(c) => c.is_alive().await,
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
                if let Some(client) = entry.client {
                    client.start_kill();
                }
            }
            return;
        }
        let inner = Arc::clone(&self.inner);
        self.handle.spawn(async move {
            stop_all_inner(&inner).await;
        });
    }
}

async fn start_inner(
    inner: &Inner,
    resolver: &ResolverSlot,
    bridge: &BridgeSlot,
    notify_tx: &broadcast::Sender<McpServerNotification>,
    id: &str,
    def: &McpServerDefinition,
    cwd: Option<PathBuf>,
) -> Result<Vec<McpToolSchema>> {
    if matches!(def.transport, McpTransport::Stdio) && def.command.trim().is_empty() {
        return Err(LitecodeError::ToolExecution(
            "MCP stdio server command must not be empty".into(),
        ));
    }
    let next_hash = definition_hash(def, cwd.as_deref());
    loop {
        {
            let mut map = inner.lock().await;
            let entry = map.entry(id.to_string()).or_insert_with(Entry::stopped);
            match entry.status {
                McpRunState::Running => {
                    let same_def = entry.def_hash.as_deref() == Some(next_hash.as_str())
                        && entry.def.as_ref() == Some(def)
                        && entry.cwd == cwd;
                    if same_def && let Some(client) = &entry.client {
                        let client_clone = Arc::clone(client);
                        let schemas = entry.schemas.clone();
                        drop(map);
                        if client_clone.is_alive().await && !client_clone.is_dirty() {
                            return Ok(schemas);
                        }
                    } else {
                        drop(map);
                    }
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
                        def_hash: Some(next_hash.clone()),
                        cwd: cwd.clone(),
                    };
                }
            }
        }
        break;
    }

    let app_resolver = resolver.read().expect("app resolver lock").clone();
    let host_bridge = bridge.read().expect("host bridge lock").clone();
    let handshake = tokio::time::timeout(
        START_TIMEOUT,
        connect_and_list(
            id,
            def,
            cwd.as_deref(),
            app_resolver,
            host_bridge,
            notify_tx.clone(),
        ),
    )
    .await;

    let mut map = inner.lock().await;
    let entry = map.entry(id.to_string()).or_insert_with(Entry::stopped);
    match handshake {
        Ok(Ok((client, schemas))) => {
            *entry = Entry {
                status: McpRunState::Running,
                error: None,
                client: Some(Arc::new(client)),
                schemas: schemas.clone(),
                def: Some(def.clone()),
                def_hash: Some(next_hash),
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
                def_hash: Some(next_hash),
                cwd,
            };
            Err(LitecodeError::ToolExecution(msg))
        }
        Err(_) => {
            let label = match &def.transport {
                McpTransport::Stdio => def.command.clone(),
                McpTransport::Remote { url, .. } => url.clone(),
                McpTransport::App { app_id, path, .. } => format!("app:{app_id}{path}"),
                McpTransport::InProcess { server_id } => format!("in-process:{server_id}"),
            };
            let msg = format!(
                "MCP start timed out after {}s ({label})",
                START_TIMEOUT.as_secs()
            );
            *entry = Entry {
                status: McpRunState::Error,
                error: Some(msg.clone()),
                client: None,
                schemas: Vec::new(),
                def: Some(def.clone()),
                def_hash: Some(next_hash),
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
        client.kill().await;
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
    resolver: &ResolverSlot,
    bridge: &BridgeSlot,
    notify_tx: &broadcast::Sender<McpServerNotification>,
    server_key: &str,
    def: &McpServerDefinition,
    cwd: Option<PathBuf>,
) -> Result<Arc<McpClient>> {
    start_inner(inner, resolver, bridge, notify_tx, server_key, def, cwd).await?;
    let map = inner.lock().await;
    let entry = map.get(server_key).ok_or_else(|| {
        LitecodeError::ToolExecution(format!("MCP server '{server_key}' is not available"))
    })?;
    entry.client.clone().ok_or_else(|| {
        LitecodeError::ToolExecution(format!("MCP server '{server_key}' is not available"))
    })
}

async fn connect_and_list(
    server_id: &str,
    def: &McpServerDefinition,
    cwd: Option<&std::path::Path>,
    app_resolver: Option<AppInstanceResolver>,
    host_bridge: Option<Arc<dyn McpHostBridge>>,
    notify_tx: broadcast::Sender<McpServerNotification>,
) -> Result<(McpClient, Vec<McpToolSchema>)> {
    let timeout = Duration::from_secs(def.call_timeout_secs());
    let client = match &def.transport {
        McpTransport::Stdio => McpClient::Stdio(McpStdioClient::spawn_with_bridge(
            server_id,
            &def.command,
            &def.args,
            &def.env,
            cwd,
            host_bridge,
            Some(notify_tx),
        )?),
        McpTransport::Remote { url, headers } => {
            McpClient::Http(McpHttpClient::remote(url.clone(), headers.clone(), timeout)?)
        }
        McpTransport::App {
            app_id,
            path,
            headers,
        } => {
            let resolver = app_resolver.ok_or_else(|| {
                LitecodeError::ToolExecution(
                    "local app MCP transport requires a running workspace app service".into(),
                )
            })?;
            McpClient::Http(McpHttpClient::app(
                app_id.clone(),
                path.clone(),
                headers.clone(),
                resolver,
                timeout,
            )?)
        }
        McpTransport::InProcess { server_id: target } => {
            let ws_root = cwd
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            match target.as_str() {
                crate::mcp::BUILTIN_MIND_SERVER_ID => {
                    let (stream, handle) = crate::tools::internal_mind::spawn_in_process_mind(ws_root);
                    let (r, w) = tokio::io::split(stream);
                    McpClient::Stdio(McpStdioClient::from_streams(
                        server_id,
                        r,
                        w,
                        host_bridge,
                        Some(notify_tx),
                        vec![handle.abort_handle()],
                    ))
                }
                other => {
                    return Err(LitecodeError::ToolExecution(format!(
                        "unknown in-process MCP server '{other}'"
                    )));
                }
            }
        }
    };
    let schemas = client.tool_schemas().await?;
    Ok((client, schemas))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{BoxFuture, McpElicitationRequest, McpElicitationResponse, McpRoot};
    use serde_json::json;

    #[tokio::test]
    async fn clear_errors_for_app_resets_only_matching_app_transport() {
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
                        transport: McpTransport::App {
                            app_id: "nocodb".into(),
                            path: "/mcp/a".into(),
                            headers: HashMap::new(),
                        },
                        ..Default::default()
                    }),
                    def_hash: None,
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
                    def_hash: None,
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

    struct LiveBridge {
        root_uri: String,
    }

    impl McpHostBridge for LiveBridge {
        fn list_roots<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, Vec<McpRoot>> {
            let uri = self.root_uri.clone();
            Box::pin(std::future::ready(vec![McpRoot {
                uri,
                name: Some("ws".into()),
            }]))
        }

        fn handle_elicitation<'a>(
            &'a self,
            _req: McpElicitationRequest,
        ) -> BoxFuture<'a, McpElicitationResponse> {
            Box::pin(std::future::ready(McpElicitationResponse::accept(
                json!({ "approved": true, "confirm": true }),
            )))
        }
    }

    /// End-to-end smoke against live `litecode-tools` + in-process `mind` MCP.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn pool_live_roundtrip_with_tools_and_mind_when_built() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let exe_suffix = if cfg!(windows) { ".exe" } else { "" };
        let tools_bin = root
            .join("target/debug")
            .join(format!("litecode-tools{exe_suffix}"));

        let ws = tempfile::tempdir().unwrap();
        let ws_uri = crate::lsp::uri::file_to_uri(ws.path());
        let pool = Arc::new(McpConnectionPool::new());
        pool.set_host_bridge(Arc::new(LiveBridge { root_uri: ws_uri }));

        if tools_bin.is_file() {
            let def = McpServerDefinition {
                command: tools_bin.display().to_string(),
                args: vec![
                    "--mode".into(),
                    "direct".into(),
                    "--workspace".into(),
                    ws.path().display().to_string(),
                    "--disable-lsp".into(),
                    "--disable-code-search".into(),
                ],
                transport: McpTransport::Stdio,
                ..Default::default()
            };
            let schemas = pool.start("core", &def, Some(ws.path().to_path_buf())).await.unwrap();
            let read_schema = schemas.iter().find(|s| s.name == "read").expect("read");
            assert!(read_schema.output_schema.is_some(), "litecode-tools must expose outputSchema");
            assert!(read_schema.annotations.is_read_only(), "read must be readOnlyHint=true");

            let write_res = pool
                .on_hub({
                    let pool = Arc::clone(&pool);
                    let def = def.clone();
                    let cwd = Some(ws.path().to_path_buf());
                    async move {
                        pool.call_on_hub(
                            "core",
                            &def,
                            cwd,
                            "write",
                            json!({ "path": "hello.txt", "content": "hi-mcp\n" }),
                            None,
                            10,
                            CancellationToken::new(),
                        )
                        .await
                    }
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(write_res["isError"], false);

            let (r1, r2) = tokio::join!(
                pool.on_hub({
                    let pool = Arc::clone(&pool);
                    let def = def.clone();
                    let cwd = Some(ws.path().to_path_buf());
                    async move {
                        pool.call_on_hub(
                            "core",
                            &def,
                            cwd,
                            "read",
                            json!({ "path": "hello.txt" }),
                            None,
                            10,
                            CancellationToken::new(),
                        )
                        .await
                    }
                }),
                pool.on_hub({
                    let pool = Arc::clone(&pool);
                    let def = def.clone();
                    let cwd = Some(ws.path().to_path_buf());
                    async move {
                        pool.call_on_hub(
                            "core",
                            &def,
                            cwd,
                            "read",
                            json!({ "path": "hello.txt" }),
                            None,
                            10,
                            CancellationToken::new(),
                        )
                        .await
                    }
                })
            );
            assert_eq!(r1.unwrap().unwrap()["structuredContent"]["lines"][0]["text"], "hi-mcp");
            assert_eq!(r2.unwrap().unwrap()["structuredContent"]["lines"][0]["text"], "hi-mcp");
            pool.stop("core").await;
        }

        {
            let def = McpServerDefinition {
                transport: McpTransport::InProcess {
                    server_id: "mind".into(),
                },
                ..Default::default()
            };
            let schemas = pool.start("mind", &def, Some(ws.path().to_path_buf())).await.unwrap();
            assert!(schemas.iter().any(|s| s.name == "todo_write"));

            let resources = pool.list_resources("mind").await.unwrap();
            assert!(resources.iter().any(|r| r.uri == "mind://todo/current"));

            pool.subscribe_resource("mind", "mind://todo/current").await.unwrap();
            let mut rx = pool.subscribe_notifications();

            let _ = pool
                .on_hub({
                    let pool = Arc::clone(&pool);
                    let def = def.clone();
                    let cwd = Some(ws.path().to_path_buf());
                    async move {
                        pool.call_on_hub(
                            "mind",
                            &def,
                            cwd,
                            "todo_write",
                            json!({ "todos": [{ "content": "ship mcp", "status": "in_progress" }] }),
                            None,
                            10,
                            CancellationToken::new(),
                        )
                        .await
                    }
                })
                .await
                .unwrap()
                .unwrap();

            let notif = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                notif,
                McpServerNotification::ResourceUpdated {
                    server_id: "mind".into(),
                    uri: "mind://todo/current".into(),
                }
            );
            let contents = pool.read_resource("mind", "mind://todo/current").await.unwrap();
            assert!(contents[0].text.as_deref().unwrap_or("").contains("ship mcp"));
            pool.stop("mind").await;
        }
    }

    #[test]
    fn definition_hash_is_order_independent_for_env_and_detects_changes() {
        let mut a = McpServerDefinition {
            command: "node".into(),
            args: vec!["server.js".into()],
            ..Default::default()
        };
        a.env.insert("A".into(), "1".into());
        a.env.insert("B".into(), "2".into());

        let mut b = McpServerDefinition {
            command: "node".into(),
            args: vec!["server.js".into()],
            ..Default::default()
        };
        b.env.insert("B".into(), "2".into());
        b.env.insert("A".into(), "1".into());

        assert_eq!(definition_hash(&a, None), definition_hash(&b, None));

        b.args.push("--port=3000".into());
        assert_ne!(definition_hash(&a, None), definition_hash(&b, None));
    }

    #[tokio::test]
    async fn reconcile_external_servers_stops_removed_and_keeps_active_and_builtins() {
        let pool = McpConnectionPool::new();
        {
            let mut map = pool.inner.lock().await;
            map.insert(
                "workspace:keep".into(),
                Entry {
                    status: McpRunState::Running,
                    error: None,
                    client: None,
                    schemas: Vec::new(),
                    def: None,
                    def_hash: None,
                    cwd: None,
                },
            );
            map.insert(
                "workspace:drop".into(),
                Entry {
                    status: McpRunState::Running,
                    error: None,
                    client: None,
                    schemas: Vec::new(),
                    def: None,
                    def_hash: None,
                    cwd: None,
                },
            );
            map.insert(
                crate::mcp::BUILTIN_MIND_POOL_KEY.into(),
                Entry {
                    status: McpRunState::Running,
                    error: None,
                    client: None,
                    schemas: Vec::new(),
                    def: None,
                    def_hash: None,
                    cwd: None,
                },
            );
        }

        let active: std::collections::HashSet<String> =
            ["workspace:keep".to_string()].into_iter().collect();
        pool.reconcile_external_servers(&active).await;

        assert_eq!(pool.snapshot("workspace:keep").await.status, McpRunState::Running);
        assert_eq!(pool.snapshot("workspace:drop").await.status, McpRunState::Stopped);
        assert_eq!(
            pool.snapshot(crate::mcp::BUILTIN_MIND_POOL_KEY).await.status,
            McpRunState::Running
        );
    }
}
