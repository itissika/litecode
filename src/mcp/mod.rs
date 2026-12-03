pub mod client;
pub mod http;
pub mod pool;

pub use client::McpStdioClient;
pub use http::{AppInstanceResolver, McpHttpClient};
pub use pool::{McpConnectionPool, McpRunState, McpServerSnapshot};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::Result;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolSchema {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub input_schema: Value,
}

pub enum McpClient {
    Stdio(McpStdioClient),
    Http(McpHttpClient),
}

impl McpClient {
    pub async fn initialize(&mut self) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.initialize().await,
            Self::Http(c) => c.initialize().await,
        }
    }

    pub async fn list_tools(&mut self) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.list_tools().await,
            Self::Http(c) => c.list_tools().await,
        }
    }

    pub fn needs_initialize(&mut self) -> bool {
        match self {
            Self::Stdio(c) => c.needs_initialize(),
            Self::Http(c) => c.needs_initialize(),
        }
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        match self {
            Self::Stdio(c) => c.call_tool(name, arguments).await,
            Self::Http(c) => c.call_tool(name, arguments).await,
        }
    }

    pub async fn tool_schemas(&mut self) -> Result<Vec<McpToolSchema>> {
        match self {
            Self::Stdio(c) => c.tool_schemas().await,
            Self::Http(c) => c.tool_schemas().await,
        }
    }

    pub async fn is_alive(&mut self) -> bool {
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

    pub fn mark_dirty(&mut self) {
        match self {
            Self::Stdio(c) => c.mark_dirty(),
            Self::Http(_) => {}
        }
    }

    pub fn set_request_timeout(&mut self, timeout: std::time::Duration) {
        match self {
            Self::Stdio(c) => c.set_request_timeout(timeout),
            Self::Http(c) => c.set_request_timeout(timeout),
        }
    }

    pub async fn kill(&mut self) {
        match self {
            Self::Stdio(c) => c.kill().await,
            Self::Http(_) => {}
        }
    }

    pub fn start_kill(&mut self) {
        match self {
            Self::Stdio(c) => c.start_kill(),
            Self::Http(_) => {}
        }
    }
}
