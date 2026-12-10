//! Autonomous live-state context providers.
//!
//! `EnvStateProvider` injects cwd/os/date; `McpResourceStateProvider` reads
//! subscribed MCP resources (e.g. `mind://todo/current`, `mind://plan/active`,
//! `mind://memory/current`, `mind://knowledge/index`) so external MCP servers
//! push context into the loop with zero mind business logic in the kernel.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use chrono::Local;
use sha2::{Digest, Sha256};

use crate::mcp::{McpConnectionPool, McpServerNotification};
use crate::session::context_box::{ContextSpineView, ContextStateUpdate};
use crate::session::manager::SessionManager;

pub type StateCollectFuture<'a> = Pin<Box<dyn Future<Output = Option<ContextStateUpdate>> + Send + 'a>>;

pub trait ContextStateProvider: Send + Sync {
    fn collect<'a>(
        &'a self,
        session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a>;
}

/// Default live-state providers for turns (`env` + optional MCP resource provider).
pub fn default_state_providers(_sessions: Arc<SessionManager>) -> Vec<Arc<dyn ContextStateProvider>> {
    vec![Arc::new(EnvStateProvider)]
}

/// Turn providers with live MCP resource projection (`mind://*` and any subscribed MCP resource).
pub fn default_state_providers_with_mcp(
    pool: Arc<McpConnectionPool>,
    server_id: impl Into<String>,
    uris: Vec<String>,
) -> Vec<Arc<dyn ContextStateProvider>> {
    let server_id = server_id.into();
    let mut providers: Vec<Arc<dyn ContextStateProvider>> = vec![Arc::new(EnvStateProvider)];
    for uri in uris {
        providers.push(Arc::new(McpResourceStateProvider::new(
            Arc::clone(&pool),
            server_id.clone(),
            uri,
        )));
    }
    providers
}

fn sha256_hex(input: &str) -> String {
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

pub struct EnvStateProvider;

impl ContextStateProvider for EnvStateProvider {
    fn collect<'a>(
        &'a self,
        _session_id: &'a str,
        cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let cwd = cwd.display().to_string().replace('\\', "/");
        let os = std::env::consts::OS.to_string();
        let date = Local::now().format("%Y-%m-%d").to_string();
        let version = format!("{cwd}|{os}|{date}");
        let result = if view.has_state("env", &version) {
            None
        } else {
            Some(ContextStateUpdate {
                key: "env".into(),
                version,
                text: format!("Environment: cwd {cwd}; os {os}; date {date}."),
                visible: false,
                display: None,
            })
        };
        Box::pin(std::future::ready(result))
    }
}

/// Generic MCP resource provider: watches `notifications/resources/updated`
/// and reads the updated URI via `resources/read`, pushing its text into the
/// kernel context spine whenever its SHA-256 content version changes.
pub struct McpResourceStateProvider {
    pool: Arc<McpConnectionPool>,
    server_id: String,
    uri: String,
    dirty: Arc<Mutex<bool>>,
}

impl McpResourceStateProvider {
    pub fn new(pool: Arc<McpConnectionPool>, server_id: String, uri: String) -> Self {
        let dirty = Arc::new(Mutex::new(true));
        let mut rx = pool.subscribe_notifications();
        let watch_server = server_id.clone();
        let watch_uri = uri.clone();
        let watch_dirty = Arc::clone(&dirty);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(McpServerNotification::ResourceUpdated { server_id, uri })
                            if server_id == watch_server && uri == watch_uri =>
                        {
                            *watch_dirty.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            *watch_dirty.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        Self {
            pool,
            server_id,
            uri,
            dirty,
        }
    }
}

impl ContextStateProvider for McpResourceStateProvider {
    fn collect<'a>(
        &'a self,
        _session_id: &'a str,
        _cwd: &'a Path,
        view: &'a ContextSpineView,
    ) -> StateCollectFuture<'a> {
        let pool = Arc::clone(&self.pool);
        let server_id = self.server_id.clone();
        let uri = self.uri.clone();
        let key = format!("mcp:{server_id}:{uri}");
        let is_dirty = {
            let mut d = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
            let prev = *d;
            *d = false;
            prev
        };
        let needs_restore = view.has_checkpoint() && view.state_version(&key).is_none();
        if !is_dirty && !needs_restore {
            return Box::pin(std::future::ready(None));
        }
        let current_ver = view.state_version(&key).map(str::to_string);
        Box::pin(async move {
            let contents = pool.read_resource(&server_id, &uri).await.ok()?;
            let text: String = contents
                .into_iter()
                .filter_map(|c| c.text)
                .filter(|t| !t.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if text.is_empty() {
                return None;
            }
            let version = sha256_hex(&text);
            if current_ver.as_deref() == Some(version.as_str()) {
                return None;
            }
            Some(ContextStateUpdate {
                key,
                version,
                text,
                visible: false,
                display: None,
            })
        })
    }
}
