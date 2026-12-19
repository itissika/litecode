pub mod builtin_servers;
pub mod client;
pub mod host_bridge;
pub mod http;
pub mod pool;

pub use builtin_servers::{
    BUILTIN_CORE_POOL_KEY, BUILTIN_CORE_SERVER_ID, BUILTIN_MIND_POOL_KEY,
    BUILTIN_MIND_SERVER_ID, builtin_mcp_server_defs, is_adapted_builtin_server,
    resolve_builtin_mcp_binary,
};
pub use client::McpStdioClient;
pub use host_bridge::{ActiveTurnSinkGuard, RuntimeMcpHostBridge};
pub use http::{AppInstanceResolver, McpHttpClient};
pub use pool::{McpConnectionPool, McpRunState, McpServerSnapshot};

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::types::Result;

pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct McpToolAnnotations {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(
        rename = "readOnlyHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub read_only_hint: Option<bool>,
    #[serde(
        rename = "destructiveHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub destructive_hint: Option<bool>,
    #[serde(
        rename = "idempotentHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub idempotent_hint: Option<bool>,
    #[serde(
        rename = "openWorldHint",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub open_world_hint: Option<bool>,
}

impl McpToolAnnotations {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.read_only_hint.is_none()
            && self.destructive_hint.is_none()
            && self.idempotent_hint.is_none()
            && self.open_world_hint.is_none()
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only_hint == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct McpToolSchema {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[ts(type = "Record<string, unknown>")]
    pub input_schema: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | null")]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "McpToolAnnotations::is_empty")]
    pub annotations: McpToolAnnotations,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpRoot {
    pub uri: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpResource {
    pub uri: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpResourceContent {
    pub uri: String,
    #[serde(rename = "mimeType", default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpElicitationRequest {
    pub server_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub message: String,
    pub requested_schema: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpElicitationResponse {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
}

impl McpElicitationResponse {
    pub fn accept(content: Value) -> Self {
        Self {
            action: "accept".into(),
            content: Some(content),
        }
    }

    pub fn decline() -> Self {
        Self {
            action: "decline".into(),
            content: None,
        }
    }

    pub fn cancel() -> Self {
        Self {
            action: "cancel".into(),
            content: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum McpServerNotification {
    ResourceUpdated {
        server_id: String,
        uri: String,
    },
    ResourcesListChanged {
        server_id: String,
    },
    ToolsListChanged {
        server_id: String,
    },
    Other {
        server_id: String,
        method: String,
        params: Value,
    },
}

/// Host-side callbacks for bidirectional MCP 2025-06-18 server->client requests & notifications.
pub trait McpHostBridge: Send + Sync + 'static {
    fn list_roots<'a>(&'a self, _server_id: &'a str) -> BoxFuture<'a, Vec<McpRoot>> {
        Box::pin(std::future::ready(Vec::new()))
    }

    fn handle_elicitation<'a>(
        &'a self,
        _req: McpElicitationRequest,
    ) -> BoxFuture<'a, McpElicitationResponse> {
        Box::pin(std::future::ready(McpElicitationResponse::decline()))
    }

    fn on_notification(&self, _notification: McpServerNotification) {}
}

pub(crate) fn parse_tool_schemas(result: &Value) -> Vec<McpToolSchema> {
    result
        .get("tools")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|tool| {
                    let name = tool.get("name")?.as_str()?.to_string();
                    let description = tool
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let input_schema = tool
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({ "type": "object", "properties": {} }));
                    let output_schema = tool
                        .get("outputSchema")
                        .filter(|v| !v.is_null())
                        .cloned();
                    let annotations = tool
                        .get("annotations")
                        .cloned()
                        .and_then(|v| serde_json::from_value::<McpToolAnnotations>(v).ok())
                        .unwrap_or_default();
                    Some(McpToolSchema {
                        name,
                        description,
                        input_schema,
                        output_schema,
                        annotations,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_resources(result: &Value) -> Vec<McpResource> {
    result
        .get("resources")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<McpResource>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn parse_resource_contents(result: &Value) -> Vec<McpResourceContent> {
    result
        .get("contents")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<McpResourceContent>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

pub enum McpClient {
    Stdio(McpStdioClient),
    Http(McpHttpClient),
}

impl McpClient {
    pub fn pid(&self) -> Option<u32> {
        match self {
            Self::Stdio(c) => c.pid(),
            Self::Http(_) => None,
        }
    }

    pub async fn initialize(&self) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.initialize().await,
            Self::Http(c) => c.initialize().await,
        }
    }

    pub async fn list_tools(&self) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.list_tools().await,
            Self::Http(c) => c.list_tools().await,
        }
    }

    pub fn needs_initialize(&self) -> bool {
        match self {
            Self::Stdio(c) => c.needs_initialize(),
            Self::Http(c) => c.needs_initialize(),
        }
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.call_tool(name, arguments).await,
            Self::Http(c) => c.call_tool(name, arguments).await,
        }
    }

    pub async fn call_tool_with_options(
        &self,
        name: &str,
        arguments: Value,
        meta: Option<Value>,
        timeout: Option<Duration>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value> {
        match self {
            Self::Stdio(c) => {
                c.call_tool_with_options(name, arguments, meta, timeout, cancel)
                    .await
            }
            Self::Http(c) => {
                c.call_tool_with_options(name, arguments, meta, timeout, cancel)
                    .await
            }
        }
    }

    pub async fn tool_schemas(&self) -> Result<Vec<McpToolSchema>> {
        match self {
            Self::Stdio(c) => c.tool_schemas().await,
            Self::Http(c) => c.tool_schemas().await,
        }
    }

    pub async fn list_resources(&self) -> Result<Vec<McpResource>> {
        match self {
            Self::Stdio(c) => c.list_resources().await,
            Self::Http(c) => c.list_resources().await,
        }
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Vec<McpResourceContent>> {
        match self {
            Self::Stdio(c) => c.read_resource(uri).await,
            Self::Http(c) => c.read_resource(uri).await,
        }
    }

    pub async fn subscribe_resource(&self, uri: &str) -> Result<()> {
        match self {
            Self::Stdio(c) => c.subscribe_resource(uri).await,
            Self::Http(c) => c.subscribe_resource(uri).await,
        }
    }

    pub async fn unsubscribe_resource(&self, uri: &str) -> Result<()> {
        match self {
            Self::Stdio(c) => c.unsubscribe_resource(uri).await,
            Self::Http(c) => c.unsubscribe_resource(uri).await,
        }
    }

    pub fn notify_roots_list_changed(&self) {
        if let Self::Stdio(c) = self {
            c.notify_roots_list_changed();
        }
    }

    pub async fn is_alive(&self) -> bool {
        match self {
            Self::Stdio(c) => c.is_alive().await,
            Self::Http(c) => c.is_alive(),
        }
    }

    pub fn is_dirty(&self) -> bool {
        match self {
            Self::Stdio(c) => c.is_dirty(),
            Self::Http(_) => false,
        }
    }

    pub fn set_request_timeout(&self, timeout: Duration) {
        match self {
            Self::Stdio(c) => c.set_request_timeout(timeout),
            Self::Http(c) => c.set_request_timeout(timeout),
        }
    }

    pub async fn kill(&self) {
        match self {
            Self::Stdio(c) => c.kill().await,
            Self::Http(_) => {}
        }
    }

    pub fn start_kill(&self) {
        match self {
            Self::Stdio(c) => c.start_kill(),
            Self::Http(_) => {}
        }
    }
}
