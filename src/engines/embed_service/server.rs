//! Child side: `litecode embed-worker` JSON line loop holding the ORT session.

use std::io::{BufReader, Write};

use anyhow::{Result, anyhow};

// The local factory never reads the broker env, so no recursion is possible.
use crate::engines::code_search::{PIPELINE_VERSION, open_local_embedder};

use super::protocol::{self, HandshakeInfo, Request, Response};

/// Never recurses into the broker: always opens the local embedder.
pub fn run_embed_worker_loop() -> Result<()> {
    let mut embedder =
        open_local_embedder().map_err(|e| anyhow!("embed-worker: open local embedder: {e}"))?;

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    while let Some(req) = protocol::read_line(&mut reader)? {
        let resp = match req {
            Request::Handshake { .. } => Response::Handshake {
                info: HandshakeInfo {
                    embedder_id: embedder.embedder_id().to_string(),
                    inference_device: embedder.inference_device().to_string(),
                    pipeline_version: PIPELINE_VERSION,
                },
            },
            Request::EmbedBatch { texts, .. } => match embedder.embed_batch(&texts) {
                Ok(vectors) => Response::Embeddings { vectors },
                Err(e) => Response::Error {
                    message: e.to_string(),
                },
            },
            Request::Shutdown { .. } => {
                protocol::write_line(&mut writer, &Response::Ok)?;
                return Ok(());
            }
        };
        protocol::write_line(&mut writer, &resp)?;
    }
    writer.flush().map_err(|e| anyhow!("embed-worker: flush: {e}"))?;
    Ok(())
}
