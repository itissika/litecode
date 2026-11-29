//! Client side of the broker: one TCP round-trip per call, no ORT locally.

use std::io::BufReader;
use std::net::TcpStream;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};

use crate::engines::code_search::Embedder;
use crate::types::{LitecodeError, Result as LiteResult};

use super::protocol::{self, EmbedPriority, HandshakeInfo, Request, Response};
use super::{CHUNK_SIZE, ENV_EMBED_ADDR, ENV_EMBED_TOKEN};

const IO_TIMEOUT: Duration = Duration::from_secs(300);

pub struct RemoteEmbedder {
    addr: String,
    token: String,
    embedder_id: &'static str,
    inference_device: &'static str,
    pipeline_version: u32,
}

impl RemoteEmbedder {
    pub fn connect(addr: &str, token: &str) -> Result<Self> {
        let info = handshake(addr, token)?;
        Ok(Self {
            addr: addr.to_string(),
            token: token.to_string(),
            embedder_id: intern(info.embedder_id),
            inference_device: intern(info.inference_device),
            pipeline_version: info.pipeline_version,
        })
    }

    /// `Some` only when a daemon broker published both env vars.
    pub fn from_env() -> Option<Result<Self>> {
        let addr = non_empty_env(ENV_EMBED_ADDR)?;
        let token = non_empty_env(ENV_EMBED_TOKEN)?;
        Some(Self::connect(&addr, &token))
    }

    pub fn pipeline_version(&self) -> u32 {
        self.pipeline_version
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    fn call(&self, req: &Request) -> Result<Response> {
        match round_trip(&self.addr, req) {
            Ok(resp) => Ok(resp),
            // Broker respawns the worker; one retry covers a broken pipe.
            Err(_) => round_trip(&self.addr, req),
        }
    }

    fn vectors(&self, req: Request) -> LiteResult<Vec<Vec<f32>>> {
        match self.call(&req) {
            Ok(Response::Embeddings { vectors }) => Ok(vectors),
            Ok(Response::Error { message }) => Err(LitecodeError::ToolExecution(message)),
            Ok(other) => Err(LitecodeError::ToolExecution(format!(
                "embed broker: unexpected reply {other:?}"
            ))),
            Err(e) => Err(LitecodeError::ToolExecution(format!("embed broker: {e}"))),
        }
    }
}

impl Embedder for RemoteEmbedder {
    fn embedder_id(&self) -> &'static str {
        self.embedder_id
    }

    fn inference_device(&self) -> &'static str {
        self.inference_device
    }

    fn embed_batch(&mut self, texts: &[String]) -> LiteResult<Vec<Vec<f32>>> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(CHUNK_SIZE) {
            let req = Request::EmbedBatch {
                token: Some(self.token.clone()),
                texts: chunk.to_vec(),
                priority: EmbedPriority::Low,
            };
            let mut vectors = self.vectors(req)?;
            // A short/long reply would silently shift vectors onto chunks.
            if vectors.len() != chunk.len() || vectors.iter().any(Vec::is_empty) {
                return Err(LitecodeError::ToolExecution(format!(
                    "embed broker: expected {} vectors, got {}",
                    chunk.len(),
                    vectors.len()
                )));
            }
            out.append(&mut vectors);
        }
        Ok(out)
    }

    fn embed_one(&mut self, text: &str) -> LiteResult<Vec<f32>> {
        let req = Request::EmbedBatch {
            token: Some(self.token.clone()),
            texts: vec![text.to_string()],
            priority: EmbedPriority::High,
        };
        let mut vectors = self.vectors(req)?;
        if vectors.len() != 1 || vectors[0].is_empty() {
            return Err(LitecodeError::ToolExecution(format!(
                "embed broker: expected 1 non-empty vector, got {}",
                vectors.len()
            )));
        }
        Ok(vectors.pop().unwrap_or_default())
    }
}

/// One leaked copy per distinct value: reconnects leak nothing new.
fn intern(value: String) -> &'static str {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static POOL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let pool = POOL.get_or_init(|| Mutex::new(HashSet::new()));
    let mut guard = pool.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = guard.get(value.as_str()) {
        return *existing;
    }
    let leaked: &'static str = Box::leak(value.into_boxed_str());
    guard.insert(leaked);
    leaked
}

fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn handshake(addr: &str, token: &str) -> Result<HandshakeInfo> {
    let req = Request::Handshake {
        token: Some(token.to_string()),
    };
    match round_trip(addr, &req)? {
        Response::Handshake { info } => Ok(info),
        Response::Error { message } => bail!("embed broker handshake: {message}"),
        other => bail!("embed broker handshake: unexpected reply {other:?}"),
    }
}

fn round_trip(addr: &str, req: &Request) -> Result<Response> {
    let stream = TcpStream::connect(addr)
        .map_err(|e| anyhow!("embed broker connect {addr}: {e}"))?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let _ = stream.set_nodelay(true);
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    protocol::write_line(&mut writer, req)?;
    protocol::read_line(&mut reader)?.ok_or_else(|| anyhow!("embed broker closed connection"))
}
