use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const ENGINE_PROTOCOL_VERSION: u32 = 1;

pub const METHOD_AUTH: &str = "engine/auth";
pub const METHOD_STATUS: &str = "engine/status";
pub const METHOD_RECONCILE: &str = "engine/reconcile";
pub const METHOD_LSP_POST_WRITE: &str = "lsp/post_write";
pub const METHOD_LSP_QUERY: &str = "lsp/query";
pub const METHOD_LSP_INSTALL: &str = "lsp/install";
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineDiscovery {
    pub protocol_version: u32,
    pub pid: u32,
    pub addr: String,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed_addr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embed_token: Option<String>,
}

impl EngineDiscovery {
    pub fn read_live(path: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(path).ok()?;
        let rec: Self = serde_json::from_str(&raw).ok()?;
        if rec.protocol_version != ENGINE_PROTOCOL_VERSION {
            return None;
        }
        if !litecode_retrieval::process::is_process_alive(rec.pid) {
            return None;
        }
        Some(rec)
    }

    pub fn write_atomic(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&tmp, payload)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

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
