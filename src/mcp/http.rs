//! Native Streamable HTTP MCP client supporting remote URLs and in-process local apps.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use super::McpToolSchema;
use crate::types::{LitecodeError, Result};

pub type AppInstanceResolver = Arc<dyn Fn(&str) -> Option<(u32, u16)> + Send + Sync>;

enum HttpEndpoint {
    Static(String),
    App {
        app_id: String,
        path: String,
        resolver: AppInstanceResolver,
    },
}

pub struct McpHttpClient {
    endpoint: HttpEndpoint,
    headers: HashMap<String, String>,
    client: reqwest::Client,
    timeout: Duration,
    next_id: AtomicU64,
    session_id: Option<String>,
    last_instance: Option<(u32, u16)>,
    initialized: bool,
}

impl McpHttpClient {
    pub fn remote(
        url: String,
        headers: HashMap<String, String>,
        timeout: Duration,
    ) -> Result<Self> {
        Self::build(HttpEndpoint::Static(url), headers, timeout)
    }

    pub fn app(
        app_id: String,
        path: String,
        headers: HashMap<String, String>,
        resolver: AppInstanceResolver,
        timeout: Duration,
    ) -> Result<Self> {
        Self::build(
            HttpEndpoint::App {
                app_id,
                path,
                resolver,
            },
            headers,
            timeout,
        )
    }

    fn build(
        endpoint: HttpEndpoint,
        headers: HashMap<String, String>,
        timeout: Duration,
    ) -> Result<Self> {
        let client = reqwest::Client::builder()
            .build()
            .map_err(|e| LitecodeError::ToolExecution(format!("build MCP HTTP client: {e}")))?;
        Ok(Self {
            endpoint,
            headers,
            client,
            timeout,
            next_id: AtomicU64::new(1),
            session_id: None,
            last_instance: None,
            initialized: false,
        })
    }

    pub fn needs_initialize(&self) -> bool {
        !self.initialized
    }

    pub fn set_request_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    pub fn is_alive(&self) -> bool {
        match &self.endpoint {
            HttpEndpoint::Static(_) => true,
            HttpEndpoint::App {
                app_id, resolver, ..
            } => resolver(app_id).is_some(),
        }
    }

    fn resolve_url(&mut self) -> Result<(String, bool)> {
        match &self.endpoint {
            HttpEndpoint::Static(url) => Ok((url.clone(), false)),
            HttpEndpoint::App {
                app_id,
                path,
                resolver,
            } => {
                let inst = resolver(app_id).ok_or_else(|| {
                    LitecodeError::ToolExecution(format!(
                        "app '{app_id}' is not running; start it in Apps first"
                    ))
                })?;
                let restarted = self.last_instance.is_some_and(|prev| prev != inst);
                if restarted {
                    self.session_id = None;
                    self.initialized = false;
                }
                self.last_instance = Some(inst);
                Ok((format!("http://127.0.0.1:{}{path}", inst.1), restarted))
            }
        }
    }

    async fn post_rpc(&mut self, url: &str, method: &str, params: Option<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        let mut req = self
            .client
            .post(url)
            .timeout(self.timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(&payload);
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(sid) = self.session_id.as_deref() {
            req = req.header("mcp-session-id", sid);
        }

        let resp = req
            .send()
            .await
            .map_err(|e| LitecodeError::ToolExecution(format!("MCP HTTP request failed: {e}")))?;
        if let Some(sid) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            self.session_id = Some(sid.to_string());
        }
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let text = resp
            .text()
            .await
            .map_err(|e| LitecodeError::ToolExecution(format!("read MCP HTTP response: {e}")))?;
        if !status.is_success() {
            let preview: String = text.trim().chars().take(300).collect();
            return Err(LitecodeError::ToolExecution(format!(
                "MCP HTTP {status}: {preview}"
            )));
        }

        let msg = extract_rpc_message(&content_type, &text, id)?;
        if let Some(err) = msg.get("error") {
            let code = err["code"].as_i64().unwrap_or(-1);
            let message = err["message"].as_str().unwrap_or("unknown MCP error");
            return Err(LitecodeError::ToolExecution(format!(
                "MCP error ({code}): {message}"
            )));
        }
        Ok(msg.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn send_request(&mut self, method: &str, params: Option<Value>) -> Result<Value> {
        let (url, restarted) = self.resolve_url()?;
        if restarted && method != "initialize" {
            self.initialize_at(&url).await?;
        }
        self.post_rpc(&url, method, params).await
    }

    async fn initialize_at(&mut self, url: &str) -> Result<Value> {
        let params = json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {
                "name": "litecode",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        let result = self.post_rpc(url, "initialize", Some(params)).await?;
        self.initialized = true;
        Ok(result)
    }

    pub async fn initialize(&mut self) -> Result<Value> {
        let (url, _) = self.resolve_url()?;
        self.initialize_at(&url).await
    }

    pub async fn list_tools(&mut self) -> Result<Value> {
        self.send_request("tools/list", Some(json!({}))).await
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.send_request(
            "tools/call",
            Some(json!({ "name": name, "arguments": arguments })),
        )
        .await
    }

    pub async fn tool_schemas(&mut self) -> Result<Vec<McpToolSchema>> {
        self.initialize().await?;
        let result = self.list_tools().await?;
        Ok(result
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
                            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                        Some(McpToolSchema {
                            name,
                            description,
                            input_schema,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }
}

fn extract_rpc_message(content_type: &str, body: &str, expected_id: u64) -> Result<Value> {
    if content_type.contains("text/event-stream") {
        let mut fallback = None;
        for line in body.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let trimmed = data.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if val.get("id").and_then(Value::as_u64) == Some(expected_id) {
                    return Ok(val);
                }
                if val.get("result").is_some() || val.get("error").is_some() {
                    fallback = Some(val);
                }
            }
        }
        return fallback.ok_or_else(|| {
            LitecodeError::ToolExecution("MCP event stream contained no JSON-RPC response".into())
        });
    }
    serde_json::from_str::<Value>(body.trim())
        .map_err(|e| LitecodeError::ToolExecution(format!("MCP JSON parse error: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, HeaderValue, header};
    use axum::response::IntoResponse;
    use axum::routing::post;
    use std::sync::atomic::AtomicU16;

    async fn spawn_mock_mcp(session_tag: &'static str) -> (u16, tokio::task::JoinHandle<()>) {
        let app = axum::Router::new()
            .route(
                "/mcp/test",
                post(
                    |State(tag): State<&'static str>, headers: HeaderMap, body: String| async move {
                        let req: Value = serde_json::from_str(&body).unwrap();
                        let id = req["id"].clone();
                        let method = req["method"].as_str().unwrap_or("");
                        let sid = headers
                            .get("mcp-session-id")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        let resp = match method {
                            "initialize" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "serverInfo": { "name": tag } }
                            }),
                            "tools/list" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "tools": [{ "name": "ping", "description": "ping", "inputSchema": { "type": "object" } }] }
                            }),
                            "tools/call" => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "content": [{ "type": "text", "text": format!("{tag}:{sid}") }] }
                            }),
                            _ => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                        };
                        let sse = format!("event: message\ndata: {resp}\n\n");
                        let mut out = (
                            [(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))],
                            sse,
                        )
                            .into_response();
                        if method == "initialize" {
                            out.headers_mut()
                                .insert("mcp-session-id", HeaderValue::from_static(tag));
                        }
                        out
                    },
                ),
            )
            .with_state(session_tag);
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (port, handle)
    }

    #[tokio::test]
    async fn app_transport_follows_live_port_and_reinitializes_on_restart() {
        let (p1, h1) = spawn_mock_mcp("gen1").await;
        let (p2, h2) = spawn_mock_mcp("gen2").await;
        let active_port = Arc::new(AtomicU16::new(p1));
        let active_pid = Arc::new(AtomicU64::new(1001));
        let port_ref = Arc::clone(&active_port);
        let pid_ref = Arc::clone(&active_pid);
        let resolver: AppInstanceResolver = Arc::new(move |id| {
            (id == "nocodb").then(|| (pid_ref.load(Ordering::SeqCst) as u32, port_ref.load(Ordering::SeqCst)))
        });

        let mut client = McpHttpClient::app(
            "nocodb".into(),
            "/mcp/test".into(),
            HashMap::new(),
            resolver,
            Duration::from_secs(5),
        )
        .unwrap();

        let schemas = client.tool_schemas().await.unwrap();
        assert_eq!(schemas.len(), 1);
        let r1 = client.call_tool("ping", json!({})).await.unwrap();
        assert_eq!(r1["content"][0]["text"], "gen1:gen1");

        // Simulate app restart on new pid + port: client must reset session & re-initialize.
        active_pid.store(2002, Ordering::SeqCst);
        active_port.store(p2, Ordering::SeqCst);
        let r2 = client.call_tool("ping", json!({})).await.unwrap();
        assert_eq!(r2["content"][0]["text"], "gen2:gen2");

        h1.abort();
        h2.abort();
    }
}
