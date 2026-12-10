//! Newline-delimited JSON wire types for broker, clients and worker.

use std::io::{BufRead, Read as _, Write};

use anyhow::{anyhow, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const MAX_LINE_BYTES: u64 = 64 * 1024 * 1024;

/// Query work strictly preempts index work between batches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedPriority {
    High,
    #[default]
    Low,
}

/// Version handshake returned by the sole worker holding the ORT session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandshakeInfo {
    pub embedder_id: String,
    pub inference_device: String,
    pub pipeline_version: u32,
}

/// One request per line. `token` is present on broker TCP requests only.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Request {
    Handshake {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    EmbedBatch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        texts: Vec<String>,
        #[serde(default)]
        priority: EmbedPriority,
    },
    Shutdown {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
}

impl Request {
    pub fn token(&self) -> Option<&str> {
        match self {
            Request::Handshake { token }
            | Request::EmbedBatch { token, .. }
            | Request::Shutdown { token } => token.as_deref(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Handshake {
        info: HandshakeInfo,
    },
    Embeddings {
        vectors: Vec<Vec<f32>>,
    },
    Ok,
    Error {
        message: String,
    },
}

pub fn write_line<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<()> {
    let mut line = serde_json::to_string(value)?;
    line.push('\n');
    writer.write_all(line.as_bytes())?;
    writer.flush()?;
    Ok(())
}

/// `Ok(None)` means clean EOF; empty lines are skipped as EOF too.
pub fn read_line<R: BufRead, T: DeserializeOwned>(reader: &mut R) -> Result<Option<T>> {
    let mut buf = String::new();
    let mut limited = (&mut *reader).take(MAX_LINE_BYTES);
    let n = limited.read_line(&mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    let line = buf.trim();
    if line.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(line)
        .map(Some)
        .map_err(|e| anyhow!("invalid json line: {e}"))
}
