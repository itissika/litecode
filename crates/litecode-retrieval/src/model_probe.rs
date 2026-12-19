//! Lightweight, zero-ORT embedding model discovery and readiness probe.

use std::path::{Path, PathBuf};

use crate::engine_wire::EmbeddingModelStatus;
use crate::error::{Error, Result};

const HF_TOKENIZER: &str = "tokenizer.json";
const HF_CONFIG: &str = "config.json";

/// Product-bundled HF layout under `{product_root}/models/`.
pub const BUNDLED_MODEL_REL: &str = "ibm-granite/granite-embedding-97m-multilingual-r2";
/// Relative path of the production WOQ ONNX artifact inside the model directory.
pub const ONNX_Q8Q4_REL: &str = "artifacts/ort-lin-q8-emb-q4-bs128-a1.onnx";
const LEGACY_ONNX_REL: &str = "artifacts/ort-lin-q8-emb-q4.onnx";

/// Per-user bundles directory shared with the desktop host (`litecodeBundlesDir`).
pub fn litecode_bundles_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(|h| PathBuf::from(h).join("AppData").join("Local"))
            })?;
        Some(local.join("litecode").join("bundles"))
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
            })?;
        Some(base.join("litecode").join("bundles"))
    }
}

pub fn bundled_model_path(product_root: &Path) -> PathBuf {
    product_root.join("models").join(BUNDLED_MODEL_REL)
}

/// Default install target when no model is found on disk yet.
pub fn expected_model_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LITECODE_MODEL_DIR") {
        let trimmed = dir.trim();
        if !trimmed.is_empty() {
            return resolve_hf_layout(Path::new(trimmed));
        }
    }
    if let Some(root) = std::env::var_os("LITECODE_BUNDLE_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(litecode_bundles_dir)
    {
        return bundled_model_path(&root);
    }
    bundled_model_path(Path::new("<product_root>"))
}

pub fn is_model_dir_ready(dir: &Path) -> bool {
    dir.join(HF_TOKENIZER).is_file()
        && dir.join(HF_CONFIG).is_file()
        && (dir.join(ONNX_Q8Q4_REL).is_file() || dir.join(LEGACY_ONNX_REL).is_file())
}

fn resolve_hf_layout(root: &Path) -> PathBuf {
    if is_model_dir_ready(root) {
        return root.to_path_buf();
    }
    let nested = root.join(BUNDLED_MODEL_REL);
    if is_model_dir_ready(&nested) {
        return nested;
    }
    let under_models = bundled_model_path(root);
    if is_model_dir_ready(&under_models) {
        return under_models;
    }
    root.to_path_buf()
}

fn model_in_bundle_root(root: &Path) -> Option<PathBuf> {
    [
        root.to_path_buf(),
        root.join(BUNDLED_MODEL_REL),
        bundled_model_path(root),
    ]
    .into_iter()
    .find(|candidate| is_model_dir_ready(candidate))
}

fn find_downloaded_model_dir() -> Option<PathBuf> {
    let explicit = std::env::var_os("LITECODE_BUNDLE_ROOT")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    explicit
        .into_iter()
        .chain(litecode_bundles_dir())
        .find_map(|root| model_in_bundle_root(&root))
        .map(|dir| {
            crate::lap::os_probe_abs(&dir)
                .unwrap_or_else(|_| crate::lap::canon_abs_lossy(&dir))
        })
}

fn find_bundled_model_dir() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent()?.to_path_buf();
        loop {
            let candidate = bundled_model_path(&dir);
            if is_model_dir_ready(&candidate) {
                return Some(
                    crate::lap::os_probe_abs(&candidate)
                        .unwrap_or_else(|_| crate::lap::canon_abs_lossy(&candidate)),
                );
            }
            match dir.parent() {
                Some(parent) if parent != dir => dir = parent.to_path_buf(),
                _ => break,
            }
        }
    }

    let candidate = source_tree_model_path()?;
    if is_model_dir_ready(&candidate) {
        return Some(
            crate::lap::os_probe_abs(&candidate)
                .unwrap_or_else(|_| crate::lap::canon_abs_lossy(&candidate)),
        );
    }
    None
}

#[cfg(debug_assertions)]
fn source_tree_model_path() -> Option<PathBuf> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for root in [Some(manifest_dir), manifest_dir.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
    {
        let candidate = bundled_model_path(root);
        if is_model_dir_ready(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(not(debug_assertions))]
fn source_tree_model_path() -> Option<PathBuf> {
    None
}

/// Directory containing ready Granite HF files (+ `artifacts/` WOQ ONNX).
pub fn model_dir() -> Result<PathBuf> {
    if let Ok(dir) = std::env::var("LITECODE_MODEL_DIR") {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            let resolved = resolve_hf_layout(&p);
            if is_model_dir_ready(&resolved) {
                return Ok(resolved);
            }
            return Err(Error::Config(format!(
                "LITECODE_MODEL_DIR={} is missing tokenizer, config, or {ONNX_Q8Q4_REL}",
                p.display()
            )));
        }
    }

    if let Some(dir) = find_downloaded_model_dir() {
        return Ok(dir);
    }

    if let Some(dir) = find_bundled_model_dir() {
        return Ok(dir);
    }

    let expected = expected_model_dir();
    Err(Error::Config(format!(
        "embed model not installed (expected at {}). Run `litecode-tools setup-model` or download it in Settings \u{2192} Engines.",
        expected.display()
    )))
}

fn inspect_model_dir(dir: &Path) -> EmbeddingModelStatus {
    let tokenizer = dir.join(HF_TOKENIZER);
    let config = dir.join(HF_CONFIG);
    let onnx = dir.join(ONNX_Q8Q4_REL);
    let legacy = dir.join(LEGACY_ONNX_REL);
    let tokenizer_found = tokenizer.is_file();
    let config_found = config.is_file();
    let onnx_found = onnx.is_file() || legacy.is_file();
    let model_path = if onnx.is_file() {
        onnx
    } else if legacy.is_file() {
        legacy
    } else {
        onnx
    };
    let ready = tokenizer_found && config_found && onnx_found;
    EmbeddingModelStatus {
        model_dir: dir.display().to_string(),
        model_path: model_path.display().to_string(),
        tokenizer_path: tokenizer.display().to_string(),
        model_found: onnx_found,
        tokenizer_found,
        ready,
    }
}

/// Non-failing probe of the local embedding model.
/// Always reports the resolved or expected `model_dir` alongside `ready`.
pub fn probe_embedding_model() -> EmbeddingModelStatus {
    match model_dir() {
        Ok(dir) => inspect_model_dir(&dir),
        Err(_) => inspect_model_dir(&expected_model_dir()),
    }
}

/// Check whether an explicit `model_dir` override or default local model is ready.
pub fn embedding_model_ready(model_dir_override: Option<&str>) -> bool {
    if let Some(dir) = model_dir_override {
        let resolved = resolve_hf_layout(Path::new(dir));
        return is_model_dir_ready(&resolved);
    }
    probe_embedding_model().ready
}
