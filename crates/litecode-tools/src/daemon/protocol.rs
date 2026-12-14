use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use litecode_retrieval::tools_config::{ENGINE_PROTOCOL_VERSION, EngineDiscovery};

pub const METHOD_AUTH: &str = "engine/auth";
pub const METHOD_STATUS: &str = "engine/status";
pub const METHOD_RECONCILE: &str = "engine/reconcile";
pub const METHOD_DAEMON_STATUS: &str = "daemon/status";
pub const METHOD_DAEMON_RECONCILE: &str = "daemon/reconcile";
pub const METHOD_LSP_POST_WRITE: &str = "lsp/post_write";
pub const METHOD_LSP_QUERY: &str = "lsp/query";
pub const METHOD_LSP_INSTALL: &str = "lsp/install";
pub const METHOD_LSP_INSTALL_STATUS: &str = "lsp/install_status";
pub const METHOD_RETRIEVAL_SEARCH: &str = "retrieval/search";
pub const METHOD_RETRIEVAL_NOTIFY_FS: &str = "retrieval/notify_fs_changes";
pub const METHOD_RETRIEVAL_REFRESH: &str = "retrieval/refresh";
pub const METHOD_DAEMON_SHUTDOWN: &str = "daemon/shutdown";
pub const METHOD_CANCEL: &str = "$/cancelRequest";

pub const ERR_INVALID_INPUT: i32 = -32602;
pub const ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const ERR_UNAVAILABLE: i32 = -32001;
pub const ERR_UNAUTHORIZED: i32 = -32003;
pub const ERR_CANCELLED: i32 = -32800;
pub const ERR_INTERNAL: i32 = -32000;

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
}

pub fn encode_ok(id: u64, result: Value) -> String {
    let resp = RpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: Some(result),
        error: None,
    };
    let mut line = serde_json::to_string(&resp).unwrap_or_else(|_| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{ERR_INTERNAL},"message":"serialize failed"}}}}"#
        )
    });
    line.push('\n');
    line
}

pub fn encode_err(id: u64, code: i32, message: impl Into<String>) -> String {
    let resp = RpcResponse {
        jsonrpc: "2.0".into(),
        id,
        result: None,
        error: Some(RpcError {
            code,
            message: message.into(),
        }),
    };
    let mut line = serde_json::to_string(&resp).unwrap_or_else(|_| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{ERR_INTERNAL},"message":"serialize failed"}}}}"#
        )
    });
    line.push('\n');
    line
}

pub fn const_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}
