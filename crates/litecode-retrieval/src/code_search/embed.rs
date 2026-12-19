//! Embedding backends: ORT CPU WOQ (production) and hash (tests / CI).
//!
//! Model layout under [`model_dir()`]: official HF `config.json` + `tokenizer.json`
//! plus self-built cold artifact `artifacts/ort-lin-q8-emb-q4-bs128-a1.onnx`.

use std::path::Path;

use crate::error::{Error, Result};

use super::ort_embed::OrtGraniteEmbedder;
use super::{EMBED_DIM, EMBEDDER_ID_ORT_Q8Q4};

/// Product default embedder id (ORT CPU WOQ Pareto).
pub const EMBEDDER_ID_PASS: &str = EMBEDDER_ID_ORT_Q8Q4;
/// Legacy alias kept for callers that still reference the old symbol name.
pub const EMBEDDER_ID_GRANITE97Q: &str = EMBEDDER_ID_ORT_Q8Q4;
pub const EMBEDDER_ID_HASH: &str = "hash";

pub use crate::engine_wire::EmbeddingModelStatus;
pub use crate::model_probe::{model_dir, probe_embedding_model};

pub trait Embedder: Send {
    fn embedder_id(&self) -> &'static str;
    /// Live inference device (`cuda-ort`, `cpu-ort`, `hash`). Captured when the
    /// ORT session (or hash stub) opens — not a compile-time feature flag.
    fn inference_device(&self) -> &'static str {
        "cpu-ort"
    }
    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
    fn embed_one(&mut self, text: &str) -> Result<Vec<f32>> {
        self.embed_batch(&[text.to_string()])
            .map(|mut v| v.pop().unwrap_or_default())
    }
}

/// Deterministic unit-norm vectors for tests without loading models.
pub struct HashEmbedder;

impl Embedder for HashEmbedder {
    fn embedder_id(&self) -> &'static str {
        EMBEDDER_ID_HASH
    }

    fn inference_device(&self) -> &'static str {
        "hash"
    }

    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        if let Ok(raw) = std::env::var("LITECODE_TEST_HASH_EMBED_DELAY_MS")
            && let Ok(ms) = raw.trim().parse::<u64>()
            && ms > 0
        {
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        Ok(texts.iter().map(|t| hash_vector(t)).collect())
    }
}

pub fn hash_vector(text: &str) -> Vec<f32> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    let mut vec = vec![0f32; EMBED_DIM];
    for (i, v) in vec.iter_mut().enumerate() {
        *v = digest[i % digest.len()] as f32 / 255.0;
    }
    normalize(&mut vec);
    vec
}

pub(crate) fn normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in vec {
            *v /= norm;
        }
    }
}


impl Embedder for OrtGraniteEmbedder {
    fn embedder_id(&self) -> &'static str {
        EMBEDDER_ID_ORT_Q8Q4
    }

    fn inference_device(&self) -> &'static str {
        self.device
    }

    fn embed_batch(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        OrtGraniteEmbedder::embed_batch(self, texts)
    }
}

fn ensure_official_cls_pooling(model_dir: &Path) -> Result<()> {
    let p = model_dir.join("1_Pooling").join("config.json");
    if !p.is_file() {
        return Ok(());
    }
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&p)
            .map_err(|e| Error::Config(format!("read {}: {e}", p.display())))?,
    )
    .map_err(|e| Error::Config(format!("parse {}: {e}", p.display())))?;
    let cls = v
        .get("pooling_mode_cls_token")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    if !cls {
        return Err(Error::Config(format!(
            "official pooling config {} requires pooling_mode_cls_token=true",
            p.display()
        )));
    }
    Ok(())
}

pub fn production_embedder_id() -> &'static str {
    if use_hash_embedder() {
        EMBEDDER_ID_HASH
    } else {
        EMBEDDER_ID_ORT_Q8Q4
    }
}

/// Local factory: hash stand-in under test, else the Granite ORT session.
/// Used by the `embed-worker` child and as the standalone fallback.
pub fn open_local_embedder() -> Result<Box<dyn Embedder>> {
    if use_hash_embedder() {
        return Ok(Box::new(HashEmbedder));
    }
    let dir = model_dir()?;
    ensure_official_cls_pooling(&dir)?;
    OrtGraniteEmbedder::try_open(&dir).map(|e| Box::new(e) as Box<dyn Embedder>)
}

/// Remote broker when the daemon exported an endpoint, else the local one.
pub fn open_production_embedder() -> Result<Box<dyn Embedder>> {
    if let Some(remote) = crate::embed_service::RemoteEmbedder::from_env() {
        match remote {
            Ok(remote) => return Ok(Box::new(remote)),
            Err(e) => {
                tracing::warn!(error = %e, "embed broker connect failed; using local embedder")
            }
        }
    }
    open_local_embedder()
}

fn use_hash_embedder() -> bool {
    cfg!(test)
        || std::env::var("LITECODE_CODE_SEARCH_USE_HASH")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

#[cfg(test)]
mod tests {}
