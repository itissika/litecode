//! Optional lightweight TCP NDJSON client for LiteCode Daemon's EmbedBroker.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const IO_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;
const CHUNK_SIZE: usize = 64;

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum EmbedPriority {
    High,
    Low,
}

#[derive(Debug, Serialize)]
#[serde(tag = "method", rename_all = "snake_case")]
enum Request {
    Handshake {
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    EmbedBatch {
        #[serde(skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        texts: Vec<String>,
        priority: EmbedPriority,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Response {
    Handshake {
        #[allow(dead_code)]
        info: serde_json::Value,
    },
    Embeddings {
        vectors: Vec<Vec<f32>>,
    },
    Ok,
    Error {
        message: String,
    },
}

pub struct RemoteEmbedder {
    addr: String,
    token: String,
}

impl RemoteEmbedder {
    pub fn connect(addr: &str, token: &str) -> Result<Self, String> {
        let req = Request::Handshake {
            token: (!token.is_empty()).then(|| token.to_string()),
        };
        match round_trip(addr, &req)? {
            Response::Handshake { .. } => Ok(Self {
                addr: addr.to_string(),
                token: token.to_string(),
            }),
            Response::Error { message } => Err(format!("embed broker handshake: {message}")),
            other => Err(format!("embed broker unexpected handshake reply: {other:?}")),
        }
    }

    pub fn embed_one(&self, text: &str) -> Result<Vec<f32>, String> {
        let req = Request::EmbedBatch {
            token: (!self.token.is_empty()).then(|| self.token.clone()),
            texts: vec![text.to_string()],
            priority: EmbedPriority::High,
        };
        match round_trip(&self.addr, &req)? {
            Response::Embeddings { mut vectors } if vectors.len() == 1 && !vectors[0].is_empty() => {
                Ok(vectors.pop().unwrap())
            }
            Response::Error { message } => Err(message),
            other => Err(format!("embed broker unexpected reply: {other:?}")),
        }
    }

    pub fn embed_batch(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut out = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(CHUNK_SIZE) {
            let req = Request::EmbedBatch {
                token: (!self.token.is_empty()).then(|| self.token.clone()),
                texts: chunk.to_vec(),
                priority: EmbedPriority::Low,
            };
            match round_trip(&self.addr, &req)? {
                Response::Embeddings { mut vectors } if vectors.len() == chunk.len() => {
                    out.append(&mut vectors);
                }
                Response::Error { message } => return Err(message),
                other => return Err(format!("embed broker unexpected batch reply: {other:?}")),
            }
        }
        Ok(out)
    }
}

fn round_trip(addr: &str, req: &Request) -> Result<Response, String> {
    let mut stream = TcpStream::connect(addr).map_err(|e| format!("connect {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_nodelay(true);

    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("write embed request: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut buf = String::new();
    let n = (&mut reader)
        .take(MAX_LINE_BYTES)
        .read_line(&mut buf)
        .map_err(|e| format!("read embed response: {e}"))?;
    if n == 0 {
        return Err("embed broker closed connection".into());
    }
    serde_json::from_str::<Response>(buf.trim()).map_err(|e| format!("invalid embed response: {e}"))
}
