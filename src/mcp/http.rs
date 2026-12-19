//! Native Streamable HTTP MCP client supporting remote URLs and in-process local apps.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    MCP_PROTOCOL_VERSION, McpResource, McpResourceContent, McpToolSchema, parse_resource_contents,
    parse_resources, parse_tool_schemas,
};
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

#[derive(Default)]
struct HttpSessionState {
    session_id: Option<String>,
    last_instance: Option<(u32, u16)>,
    initialized: bool,
}

pub struct McpHttpClient {
    endpoint: HttpEndpoint,
    headers: HashMap<String, String>,
    client: reqwest::Client,
    timeout_ms: AtomicU64,
    next_id: AtomicU64,
    session: Mutex<HttpSessionState>,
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
            timeout_ms: AtomicU64::new(timeout.as_millis().max(1) as u64),
            next_id: AtomicU64::new(1),
            session: Mutex::new(HttpSessionState::default()),
        })
    }

    pub fn needs_initialize(&self) -> bool {
        !self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .initialized
    }

    pub fn set_request_timeout(&self, timeout: Duration) {
        if !timeout.is_zero() {
            self.timeout_ms
                .store(timeout.as_millis().max(1) as u64, Ordering::Relaxed);
        }
    }

    fn default_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.load(Ordering::Relaxed))
    }

    pub fn is_alive(&self) -> bool {
        match &self.endpoint {
            HttpEndpoint::Static(_) => true,
            HttpEndpoint::App {
                app_id, resolver, ..
            } => resolver(app_id).is_some(),
        }
    }

    fn resolve_url(&self) -> Result<(String, bool)> {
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
                let mut state = self.session.lock().unwrap_or_else(|e| e.into_inner());
                let restarted = state.last_instance.is_some_and(|prev| prev != inst);
                if restarted {
                    state.session_id = None;
                    state.initialized = false;
                }
                state.last_instance = Some(inst);
                Ok((format!("http://127.0.0.1:{}{path}", inst.1), restarted))
            }
        }
    }

    async fn post_rpc(
        &self,
        url: &str,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params {
            payload["params"] = p;
        }
        let session_id = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_id
            .clone();

        let mut req = self
            .client
            .post(url)
            .timeout(timeout)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(
                reqwest::header::ACCEPT,
                "application/json, text/event-stream",
            )
            .json(&payload);
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(sid) = session_id.as_deref() {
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
            self.session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .session_id = Some(sid.to_string());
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

    async fn send_request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Option<Duration>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value> {
        let (url, restarted) = self.resolve_url()?;
        if restarted && method != "initialize" {
            self.initialize_at(&url).await?;
        }
        let eff_timeout = timeout.unwrap_or_else(|| self.default_timeout());
        let fut = self.post_rpc(&url, method, params, eff_timeout);
        match cancel {
            Some(tok) => {
                tokio::select! {
                    biased;
                    _ = tok.cancelled() => Err(LitecodeError::ToolExecution(format!("MCP request cancelled ({method})"))),
                    res = fut => res,
                }
            }
            None => fut.await,
        }
    }

    async fn initialize_at(&self, url: &str) -> Result<Value> {
        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "litecode",
                "version": env!("CARGO_PKG_VERSION"),
            }
        });
        let result = self
            .post_rpc(url, "initialize", Some(params), self.default_timeout())
            .await?;
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .initialized = true;
        Ok(result)
    }

    pub async fn initialize(&self) -> Result<Value> {
        let (url, _) = self.resolve_url()?;
        self.initialize_at(&url).await
    }

    pub async fn list_tools(&self) -> Result<Value> {
        self.send_request("tools/list", Some(json!({})), None, None)
            .await
    }

    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value> {
        self.call_tool_with_options(name, arguments, None, None, None)
            .await
    }

    pub async fn call_tool_with_options(
        &self,
        name: &str,
        arguments: Value,
        meta: Option<Value>,
        timeout: Option<Duration>,
        cancel: Option<&CancellationToken>,
    ) -> Result<Value> {
        let mut params = json!({ "name": name, "arguments": arguments });
        if let Some(m) = meta
            && let Some(obj) = params.as_object_mut()
        {
            obj.insert("_meta".into(), m);
        }
        self.send_request("tools/call", Some(params), timeout, cancel)
            .await
    }

    pub async fn tool_schemas(&self) -> Result<Vec<McpToolSchema>> {
        self.initialize().await?;
        let result = self.list_tools().await?;
        Ok(parse_tool_schemas(&result))
    }

    pub async fn list_resources(&self) -> Result<Vec<McpResource>> {
        let result = self
            .send_request("resources/list", Some(json!({})), None, None)
            .await?;
        Ok(parse_resources(&result))
    }

    pub async fn read_resource(&self, uri: &str) -> Result<Vec<McpResourceContent>> {
        let result = self
            .send_request("resources/read", Some(json!({ "uri": uri })), None, None)
            .await?;
        Ok(parse_resource_contents(&result))
    }

    pub async fn subscribe_resource(&self, uri: &str) -> Result<()> {
        let _ = self
            .send_request(
                "resources/subscribe",
                Some(json!({ "uri": uri })),
                None,
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn unsubscribe_resource(&self, uri: &str) -> Result<()> {
        let _ = self
            .send_request(
                "resources/unsubscribe",
                Some(json!({ "uri": uri })),
                None,
                None,
            )
            .await?;
        Ok(())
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
                                "result": {
                                    "tools": [{
                                        "name": "ping",
                                        "description": "ping",
                                        "inputSchema": { "type": "object" },
                                        "outputSchema": { "type": "object", "properties": { "pong": { "type": "boolean" } } },
                                        "annotations": { "readOnlyHint": true, "destructiveHint": false }
                                    }]
                                }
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
            (id == "nocodb").then(|| {
                (
                    pid_ref.load(Ordering::SeqCst) as u32,
                    port_ref.load(Ordering::SeqCst),
                )
            })
        });

        let client = McpHttpClient::app(
            "nocodb".into(),
            "/mcp/test".into(),
            HashMap::new(),
            resolver,
            Duration::from_secs(5),
        )
        .unwrap();

        let schemas = client.tool_schemas().await.unwrap();
        assert_eq!(schemas.len(), 1);
        assert!(schemas[0].output_schema.is_some());
        assert_eq!(schemas[0].annotations.read_only_hint, Some(true));
        let r1 = client.call_tool("ping", json!({})).await.unwrap();
        assert_eq!(r1["content"][0]["text"], "gen1:gen1");

        active_pid.store(2002, Ordering::SeqCst);
        active_port.store(p2, Ordering::SeqCst);
        let r2 = client.call_tool("ping", json!({})).await.unwrap();
        assert_eq!(r2["content"][0]["text"], "gen2:gen2");

        h1.abort();
        h2.abort();
    }
}
